//! The apps inside a project folder. One folder can hold several (two
//! Next.js sites, a Symfony API, a Go service…): each is found from its
//! marker files, with its frameworks, how to run it and on which port.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use phorge_config::{FrameworkDef, Plugin};

use crate::framework::Framework;
use crate::js::JsKind;

/// How deep below the project root apps are looked for (`apps/web/site`).
const MAX_DEPTH: usize = 4;

const MARKERS: [&str; 12] = [
    "package.json",
    "composer.json",
    "go.mod",
    "Cargo.toml",
    "pyproject.toml",
    "requirements.txt",
    "manage.py",
    "artisan",
    "wp-config.php",
    "wp-load.php",
    "Gemfile",
    "mix.exs",
];

/// Folders whose marker files are not apps of the project.
const SKIP: [&str; 10] = [
    "node_modules",
    "vendor",
    "target",
    "dist",
    "build",
    "test",
    "tests",
    "fixtures",
    "__tests__",
    "__fixtures__",
];

const COMPOSE: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yml",
    "docker-compose.yaml",
];

/// A folder with its own dependencies: tools (tests, Composer, language
/// servers, the framework panel) work from there.
#[derive(Debug, Clone)]
pub struct Module {
    pub dir: PathBuf,
    /// The path in the project, or the project's name for its root.
    pub name: String,
    pub framework: Option<Framework>,
    pub js: Option<JsKind>,
    /// Frameworks from plugins: (plugin key, definition).
    pub community: Vec<(String, FrameworkDef)>,
}

impl Module {
    pub fn has_framework(&self) -> bool {
        self.framework.is_some() || self.js.is_some() || !self.community.is_empty()
    }

    pub fn frameworks(&self) -> Vec<&str> {
        self.framework
            .map(Framework::name)
            .into_iter()
            .chain(self.js.map(JsKind::name))
            .chain(self.community.iter().map(|(_, f)| f.name.as_str()))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// A package.json script: package manager, script name and body.
    Node {
        pm: &'static str,
        script: String,
        body: String,
    },
    Symfony,
    Artisan,
    /// PHP's built-in server on a document root ("" = the folder).
    PhpServer(&'static str),
    /// `go run <package>`.
    Go(String),
    Cargo,
    Django,
    /// uvicorn, with `module:app`.
    FastApi(&'static str),
    Flask,
    /// `docker compose up`.
    Compose,
}

/// Something Phorge can start.
#[derive(Debug, Clone)]
pub struct Runnable {
    /// The folder, plus `#…` for a second thing to run in it.
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    /// "Next.js", "Symfony", "Go · Gin"…
    pub stack: String,
    pub launch: Launch,
    pub port: Option<u16>,
    /// Started by "Run all" unless the user says otherwise.
    pub run_all: bool,
    /// Why it is not part of "Run all".
    pub note: String,
}

/// What command lines need to know about this computer.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub php: String,
    pub go: String,
    pub python: String,
    /// The Symfony CLI is installed.
    pub symfony_cli: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Found {
    pub modules: Vec<Module>,
    pub runnables: Vec<Runnable>,
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

/// The path in the project with `/`, or the folder's name for the root.
fn label(root: &Path, dir: &Path) -> String {
    let rel = dir
        .strip_prefix(root)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    if rel.is_empty() {
        dir.file_name()
            .map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into())
    } else {
        rel
    }
}

/// Finds the apps of a project from its file list (which already leaves
/// out ignored files). Reads the marker files only.
pub fn scan(root: &Path, files: &[PathBuf], plugins: &[Plugin]) -> Found {
    let extra: BTreeSet<&str> = plugins
        .iter()
        .flat_map(|p| &p.manifest.frameworks)
        .flat_map(|f| &f.detect.files)
        .map(String::as_str)
        .filter(|f| !f.contains(['/', '\\']))
        .collect();
    let mut dirs = BTreeSet::from([root.to_path_buf()]);
    let mut composes: Vec<PathBuf> = Vec::new();
    for f in files {
        let (Some(name), Some(dir)) = (f.file_name().and_then(|n| n.to_str()), f.parent()) else {
            continue;
        };
        let compose = COMPOSE.contains(&name);
        if !compose && !MARKERS.contains(&name) && !extra.contains(name) {
            continue;
        }
        let Ok(rel) = dir.strip_prefix(root) else {
            continue;
        };
        let parts: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
        if parts.len() > MAX_DEPTH
            || parts
                .iter()
                .any(|c| c.starts_with('.') || SKIP.contains(&c.as_ref()))
        {
            continue;
        }
        if !compose {
            dirs.insert(dir.to_path_buf());
        } else if !composes.iter().any(|c| c.parent() == Some(dir)) {
            composes.push(f.clone());
        }
    }

    let mut out = Found::default();
    // Parents come before their children in a BTreeSet of paths.
    for dir in dirs {
        module(root, &dir, plugins, &mut out);
    }
    // A root script that starts every workspace replaces theirs.
    if let Some(starter) = out
        .runnables
        .iter()
        .find(|r| {
            r.dir == root
                && matches!(&r.launch, Launch::Node { body, .. } if starts_workspaces(body))
        })
        .map(|r| r.id.clone())
    {
        for r in &mut out.runnables {
            if r.id != starter && matches!(r.launch, Launch::Node { .. }) {
                r.run_all = false;
                r.note = "started by the root's script".into();
            }
        }
    }
    for file in composes {
        compose(root, &file, &mut out.runnables);
    }
    let rank = |l: &Launch| match l {
        Launch::Compose => 0,
        Launch::Node { .. } => 2,
        _ => 1,
    };
    out.runnables
        .sort_by(|a, b| (rank(&a.launch), &a.dir).cmp(&(rank(&b.launch), &b.dir)));
    out
}

fn module(root: &Path, dir: &Path, plugins: &[Plugin], out: &mut Found) {
    let above: Vec<&Module> = out
        .modules
        .iter()
        .filter(|m| m.dir != dir && dir.starts_with(&m.dir))
        .collect();
    // The plugins and themes of a WordPress site belong to the site.
    if above
        .iter()
        .any(|m| m.framework == Some(Framework::WordPress))
    {
        return;
    }
    let mut m = Module {
        dir: dir.to_path_buf(),
        name: label(root, dir),
        framework: crate::framework::detect(dir),
        js: crate::js::detect(dir),
        community: crate::community::detect_all(plugins, dir),
    };
    // A workspace root already shows the frameworks of its members.
    m.community.retain(|(k, f)| {
        !above.iter().any(|a| {
            a.community
                .iter()
                .any(|(ak, af)| ak == k && af.name == f.name)
        })
    });
    let runs = runnables(root, dir, &m);
    let own = MARKERS
        .iter()
        .any(|f| dir.join(f).is_file() && !above.iter().any(|a| a.dir.join(f).is_file()));
    if m.has_framework() || !runs.is_empty() || own {
        out.modules.push(m);
        out.runnables.extend(runs);
    }
}

fn starts_workspaces(body: &str) -> bool {
    [
        "turbo",
        "nx ",
        "lerna",
        "concurrently",
        "pnpm -r",
        "--recursive",
        "--filter",
        "--parallel",
        "workspace",
    ]
    .iter()
    .any(|w| body.contains(w))
}

/// The package manager of a folder: its lock file, else the workspace's.
fn package_manager(root: &Path, dir: &Path) -> &'static str {
    dir.ancestors()
        .take_while(|d| d.starts_with(root))
        .map(crate::js::package_manager)
        .find(|pm| *pm != "npm")
        .unwrap_or("npm")
}

fn node(root: &Path, dir: &Path) -> Option<Launch> {
    let scripts = crate::js::scripts(dir);
    let get = |n: &str| scripts.iter().find(|(k, _)| k == n);
    let (script, body) = ["dev", "start:dev", "serve", "start"]
        .into_iter()
        .find_map(get)
        // `encore dev` builds once; the watcher keeps going.
        .map(|s| {
            if s.1.trim().starts_with("encore dev") && !s.1.contains("--watch") {
                get("watch").unwrap_or(s)
            } else {
                s
            }
        })?;
    Some(Launch::Node {
        pm: package_manager(root, dir),
        script: script.clone(),
        body: body.clone(),
    })
}

fn python(dir: &Path) -> Option<(Launch, &'static str, u16)> {
    if dir.join("manage.py").is_file() {
        return Some((Launch::Django, "Django", 8000));
    }
    let deps =
        (read(&dir.join("requirements.txt")) + &read(&dir.join("pyproject.toml"))).to_lowercase();
    if deps.contains("fastapi") {
        let app = [
            ("main.py", "main:app"),
            ("app/main.py", "app.main:app"),
            ("src/main.py", "src.main:app"),
            ("app.py", "app:app"),
        ]
        .into_iter()
        .find(|(f, _)| read(&dir.join(f)).contains("FastAPI("))?;
        return Some((Launch::FastApi(app.1), "FastAPI", 8000));
    }
    let flask =
        deps.contains("flask") && ["app.py", "wsgi.py"].iter().any(|f| dir.join(f).is_file());
    flask.then_some((Launch::Flask, "Flask", 5000))
}

fn go_target(dir: &Path) -> Option<String> {
    let is_main = |d: &Path| {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let p = e.path();
                p.extension().is_some_and(|x| x == "go")
                    && !p.to_string_lossy().ends_with("_test.go")
                    && read(&p).lines().any(|l| l.trim_end() == "package main")
            })
    };
    if is_main(dir) {
        return Some(".".into());
    }
    let mut cmds: Vec<String> = std::fs::read_dir(dir.join("cmd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| is_main(&e.path()))
        .map(|e| format!("./cmd/{}", e.file_name().to_string_lossy()))
        .collect();
    cmds.sort();
    cmds.into_iter().next()
}

fn cargo_runs(dir: &Path) -> bool {
    let text = read(&dir.join("Cargo.toml"));
    text.contains("[package]")
        && (dir.join("src").join("main.rs").is_file() || text.contains("[[bin]]"))
}

fn runnables(root: &Path, dir: &Path, m: &Module) -> Vec<Runnable> {
    let mut v: Vec<(Launch, String, Option<u16>)> = Vec::new();
    let exposed = dockerfile_port(&read(&dir.join("Dockerfile")));
    let plugin_names = m
        .community
        .iter()
        .map(|(_, f)| f.name.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let with_plugins = |base: &str| {
        if plugin_names.is_empty() {
            base.to_owned()
        } else {
            format!("{base} · {plugin_names}")
        }
    };
    // Where plugin frameworks say they listen (`http://localhost:8080`).
    let plugin_port = m.community.iter().find_map(|(_, f)| {
        f.base_url
            .trim_end_matches('/')
            .rsplit(':')
            .next()?
            .parse()
            .ok()
    });

    match m.framework {
        Some(Framework::Symfony) => {
            v.push((Launch::Symfony, "Symfony".into(), exposed.or(Some(8000))))
        }
        Some(Framework::Laravel) => {
            v.push((Launch::Artisan, "Laravel".into(), exposed.or(Some(8000))))
        }
        // A site only: a plugin or a theme does not run by itself.
        Some(Framework::WordPress) if dir.join("wp-load.php").is_file() => {
            v.push((Launch::PhpServer(""), "WordPress".into(), Some(8080)));
        }
        None if dir.join("composer.json").is_file()
            && dir.join("public").join("index.php").is_file() =>
        {
            v.push((
                Launch::PhpServer("public"),
                "PHP".into(),
                exposed.or(Some(8000)),
            ));
        }
        _ => {}
    }
    if let Some((l, name, port)) = python(dir) {
        v.push((l, name.into(), exposed.or(Some(port))));
    }
    if dir.join("go.mod").is_file()
        && let Some(t) = go_target(dir)
    {
        v.push((Launch::Go(t), with_plugins("Go"), exposed.or(plugin_port)));
    }
    if cargo_runs(dir) {
        v.push((Launch::Cargo, with_plugins("Rust"), exposed.or(plugin_port)));
    }
    if let Some(l) = node(root, dir) {
        let Launch::Node { body, .. } = &l else {
            return Vec::new();
        };
        let (tool, default) = node_tool(body);
        let name = match (m.js, tool) {
            (Some(k), _) => k.name(),
            (None, Some(t)) => t,
            _ => "Node.js",
        };
        // A Vite site's image serves the built files: another port.
        let exposed = exposed.filter(|_| tool != Some("Vite") && v.is_empty());
        let port = port_in(body).or(exposed).or(default);
        v.push((l, name.into(), port));
    }

    let name = label(root, dir);
    let example = name.split('/').any(|p| p == "examples" || p == "example");
    v.into_iter()
        .enumerate()
        .map(|(i, (launch, stack, port))| Runnable {
            id: if i == 0 {
                dir.display().to_string()
            } else {
                format!("{}#{i}", dir.display())
            },
            name: if i == 0 {
                name.clone()
            } else {
                format!("{name} ({stack})")
            },
            dir: dir.to_path_buf(),
            stack,
            launch,
            port,
            run_all: !example,
            note: if example {
                "an example".into()
            } else {
                String::new()
            },
        })
        .collect()
}

/// The dev server a script runs, when it takes `--port`, and its port.
fn node_tool(body: &str) -> (Option<&'static str>, Option<u16>) {
    let has = |w: &str| {
        body.split(|c: char| c.is_whitespace() || c == '/' || c == '\\')
            .any(|t| t == w)
    };
    if has("next") {
        (Some("Next.js"), Some(3000))
    } else if has("nuxt") || has("nuxi") {
        (Some("Nuxt"), Some(3000))
    } else if has("astro") {
        (Some("Astro"), Some(4321))
    } else if has("vite") {
        (Some("Vite"), Some(5173))
    } else if has("ng") {
        (Some("Angular"), Some(4200))
    } else if has("react-scripts") {
        (None, Some(3000))
    } else {
        (None, None)
    }
}

/// `--port 3001`, `--port=3001`, `-p 3001` or `PORT=3001` in a script.
fn port_in(body: &str) -> Option<u16> {
    let mut it = body.split_whitespace();
    while let Some(t) = it.next() {
        if t == "--port" || t == "-p" {
            return it.next()?.parse().ok();
        }
        if let Some(p) = t
            .strip_prefix("--port=")
            .or_else(|| t.strip_prefix("PORT="))
        {
            return p.parse().ok();
        }
    }
    None
}

/// The first port a Dockerfile exposes, unless it is a web server's.
fn dockerfile_port(text: &str) -> Option<u16> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("EXPOSE "))
        .filter_map(|l| l.split(['/', ' ']).find(|t| !t.is_empty())?.parse().ok())
        .find(|p| *p >= 1024)
}

/// What a Compose file starts: whether `up` builds images, and every
/// folder its services are built from.
fn compose_builds(dir: &Path, text: &str) -> (bool, Vec<PathBuf>) {
    let mut contexts = Vec::new();
    let mut builds = false;
    // The service being read: (builds an image, only in a profile).
    let mut cur = (false, false);
    let mut in_services = false;
    let mut level = None;
    let mut add = |v: &str| {
        let v = v.trim().trim_matches(['"', '\'']);
        if !v.is_empty() && !v.starts_with(['#', '$']) {
            contexts.push(normalize(&dir.join(v)));
        }
    };
    for line in text.lines() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let lead = line.len() - t.len();
        if lead == 0 {
            in_services = t.trim_end() == "services:";
            level = None;
        }
        if !in_services || lead == 0 {
            continue;
        }
        if lead == *level.get_or_insert(lead) {
            builds |= cur == (true, false);
            cur = (false, false);
        } else if let Some(v) = t.strip_prefix("build:") {
            cur.0 = true;
            add(v);
        } else if let Some(v) = t.strip_prefix("context:") {
            add(v);
        } else if t.starts_with("profiles:") {
            cur.1 = true;
        }
    }
    builds |= cur == (true, false);
    (builds, contexts)
}

/// Resolves `.` and `..` without touching the disk.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn compose(root: &Path, file: &Path, all: &mut Vec<Runnable>) {
    let Some(dir) = file.parent() else { return };
    let (builds, contexts) = compose_builds(dir, &read(file));
    let shown = file
        .strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/");
    if !builds {
        // The development services build this one themselves (a profile).
        for r in all.iter_mut().filter(|r| contexts.contains(&r.dir)) {
            r.run_all = false;
            r.note = format!("{shown} runs it in Docker");
        }
    }
    all.push(Runnable {
        id: format!("{}#compose", dir.display()),
        name: if dir == root {
            "services".into()
        } else {
            format!("{} services", label(root, dir))
        },
        dir: dir.to_path_buf(),
        stack: "Docker Compose".into(),
        launch: Launch::Compose,
        port: None,
        run_all: !builds,
        note: if builds {
            "builds the apps as images".into()
        } else {
            String::new()
        },
    });
}

/// Gives each app its own port: `chosen` (from the settings) wins, then
/// apps that cannot be told a port, then the others in order.
pub fn assign_ports(apps: &[Runnable], chosen: impl Fn(&str) -> Option<u16>) -> Vec<Option<u16>> {
    let mut ports: Vec<Option<u16>> = apps.iter().map(|a| chosen(&a.id)).collect();
    let mut used: Vec<u16> = ports.iter().flatten().copied().collect();
    let fixed = |l: &Launch| matches!(l, Launch::Go(_) | Launch::Cargo);
    for pass in [true, false] {
        for (i, a) in apps.iter().enumerate() {
            let Some(mut p) = a
                .port
                .filter(|_| ports[i].is_none() && fixed(&a.launch) == pass)
            else {
                continue;
            };
            while !pass && used.contains(&p) && p < u16::MAX {
                p += 1;
            }
            used.push(p);
            ports[i] = Some(p);
        }
    }
    ports
}

fn quote(exe: &str) -> String {
    if exe.contains(' ') && !exe.starts_with('"') {
        format!("\"{exe}\"")
    } else {
        exe.to_owned()
    }
}

/// The command line that starts an app.
pub fn command(r: &Runnable, port: Option<u16>, tools: &Tools) -> String {
    let php = quote(&tools.php);
    let port_or = |d: u16| port.unwrap_or(d);
    match &r.launch {
        Launch::Node { pm, script, body } => {
            let base = format!("{pm} run {script}");
            match port {
                Some(p) if node_tool(body).0.is_some() && port_in(body) != Some(p) => {
                    // npm keeps options for itself without `--`.
                    let sep = if *pm == "npm" { " --" } else { "" };
                    format!("{base}{sep} --port {p}")
                }
                _ => base,
            }
        }
        Launch::Symfony if tools.symfony_cli => format!(
            "symfony server:start --no-tls --allow-http --port={}",
            port_or(8000)
        ),
        Launch::Symfony => format!("{php} -S localhost:{} -t public", port_or(8000)),
        Launch::Artisan => format!("{php} artisan serve --port={}", port_or(8000)),
        Launch::PhpServer("") => format!("{php} -S localhost:{}", port_or(8080)),
        Launch::PhpServer(docroot) => {
            format!("{php} -S localhost:{} -t {docroot}", port_or(8000))
        }
        Launch::Go(target) => format!("{} run {target}", quote(&tools.go)),
        Launch::Cargo => "cargo run".into(),
        Launch::Django => format!(
            "{} manage.py runserver {}",
            python_exe(&r.dir, tools),
            port_or(8000)
        ),
        Launch::FastApi(app) => format!(
            "{} -m uvicorn {app} --reload --port {}",
            python_exe(&r.dir, tools),
            port_or(8000)
        ),
        Launch::Flask => format!(
            "{} -m flask run --debug --port {}",
            python_exe(&r.dir, tools),
            port_or(5000)
        ),
        Launch::Compose => "docker compose up".into(),
    }
}

/// The folder's virtual environment, else the chosen Python.
fn python_exe(dir: &Path, tools: &Tools) -> String {
    let exe = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    };
    [".venv", "venv"]
        .iter()
        .map(|v| dir.join(v).join(exe))
        .find(|p| p.is_file())
        .map_or_else(|| quote(&tools.python), |p| quote(&p.display().to_string()))
}

/// The dependencies an app still needs: the installer to run.
pub fn missing_deps(r: &Runnable, root: &Path, composer: &str) -> Option<String> {
    match &r.launch {
        Launch::Node { pm, .. } => {
            let there = r
                .dir
                .ancestors()
                .take_while(|d| d.starts_with(root))
                .any(|d| d.join("node_modules").is_dir());
            (!there).then(|| format!("{pm} install"))
        }
        Launch::Symfony | Launch::Artisan | Launch::PhpServer("public") => {
            (r.dir.join("composer.json").is_file() && !r.dir.join("vendor").is_dir())
                .then(|| format!("{composer} install"))
        }
        _ => None,
    }
}

/// PHP settings kept with an app: a `.php/` folder of `.ini` files (extra
/// extensions, for example) is read on top of the usual php.ini. `php` is
/// the PHP that will read them: another PHP's ini files are left out.
pub fn php_env(dir: &Path, php: &str) -> Option<(String, OsString)> {
    let key = "PHP_INI_SCAN_DIR";
    let scan = std::env::var_os(key);
    let foreign = scan
        .as_deref()
        .is_some_and(|s| crate::toolchains::scan_dir_is_foreign(s, Path::new(php)));
    let ini = dir.join(".php");
    let any = std::fs::read_dir(&ini)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().extension().is_some_and(|x| x == "ini"));
    if !any {
        return foreign.then(|| (key.into(), OsString::new()));
    }
    // An empty entry stands for the folder PHP was built with.
    let mut v = scan.filter(|_| !foreign).unwrap_or_default();
    if v.is_empty()
        && let Some(d) = ext_dir_ini(Path::new(php))
    {
        v.push(d);
    }
    v.push(if cfg!(windows) { ";" } else { ":" });
    v.push(ini);
    Some((key.into(), v))
}

/// Windows builds of PHP look for extensions in `C:\php\ext` until a
/// php.ini says otherwise. For one without php.ini: a folder with an ini
/// file that points to the `ext` folder next to it.
fn ext_dir_ini(php: &Path) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let home = php.parent().filter(|d| !d.as_os_str().is_empty())?;
    let ext = home.join("ext");
    if !cfg!(windows) || !ext.is_dir() || home.join("php.ini").is_file() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ext.hash(&mut h);
    let dir = std::env::temp_dir()
        .join("phorge-php")
        .join(format!("{:x}", h.finish()));
    std::fs::create_dir_all(&dir).ok()?;
    let text = format!("extension_dir=\"{}\"\n", ext.display());
    std::fs::write(dir.join("extension_dir.ini"), text).ok()?;
    Some(dir)
}

/// Whether a program is on the PATH.
pub fn on_path(name: &str) -> bool {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|e| format!("{name}.{e}"))
            .collect()
    } else {
        vec![name.to_owned()]
    };
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| names.iter().any(|n| d.join(n).is_file()))
    })
}

/// Something on this computer answers on `port`.
pub fn port_open(port: u16) -> bool {
    let ms = Duration::from_millis(150);
    [
        std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::net::SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
    ]
    .iter()
    .any(|a| std::net::TcpStream::connect_timeout(a, ms).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> (PathBuf, Vec<PathBuf>) {
        let root = std::env::temp_dir().join(format!("phorge-apps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut out = Vec::new();
        for (f, text) in files {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            // The paths a scan gives: native separators.
            out.push(p.components().collect());
        }
        (root, out)
    }

    fn tools() -> Tools {
        Tools {
            php: "php".into(),
            go: "go".into(),
            python: "python".into(),
            symfony_cli: true,
        }
    }

    /// (name, stack, port, in "Run all", command) of each app.
    fn brief(f: &Found) -> Vec<(String, String, Option<u16>, bool, String)> {
        let ports = assign_ports(&f.runnables, |_| None);
        f.runnables
            .iter()
            .zip(ports)
            .map(|(r, p)| {
                (
                    r.name.clone(),
                    r.stack.clone(),
                    p,
                    r.run_all,
                    command(r, p, &tools()),
                )
            })
            .collect()
    }

    fn row(
        n: &str,
        s: &str,
        p: Option<u16>,
        all: bool,
        c: &str,
    ) -> (String, String, Option<u16>, bool, String) {
        (n.into(), s.into(), p, all, c.into())
    }

    const NEXT: &str = r#"{"scripts":{"dev":"next dev","start":"next start"},"dependencies":{"next":"16","react":"19"}}"#;

    #[test]
    fn two_next_apps_symfony_and_go() {
        let (root, files) = project(
            "mixed",
            &[
                ("frontend/package.json", NEXT),
                ("frontend/pnpm-lock.yaml", ""),
                ("frontend/Dockerfile", "FROM node\nEXPOSE 3000\n"),
                ("backoffice/package.json", NEXT),
                ("backoffice/pnpm-lock.yaml", ""),
                (
                    "backend/composer.json",
                    r#"{"require":{"symfony/framework-bundle":"7.4"}}"#,
                ),
                ("backend/bin/console", ""),
                (
                    "backend/compose.yaml",
                    "services:\n  database:\n    image: postgres\n  chat:\n    profiles: [\"chat\"]\n    build:\n      context: ../chat-api\n",
                ),
                ("chat-api/go.mod", "module x\n"),
                ("chat-api/main.go", "package main\n"),
                ("chat-api/Dockerfile", "EXPOSE 8080\n"),
                (
                    "docker-compose.yaml",
                    "services:\n  api:\n    build:\n      context: ./backend\n  db:\n    image: x\n",
                ),
                ("backend/vendor/a/b/composer.json", "{}"),
            ],
        );
        let f = scan(&root, &files, &[]);
        assert_eq!(
            brief(&f),
            vec![
                row(
                    "services",
                    "Docker Compose",
                    None,
                    false,
                    "docker compose up"
                ),
                row(
                    "backend services",
                    "Docker Compose",
                    None,
                    true,
                    "docker compose up"
                ),
                row(
                    "backend",
                    "Symfony",
                    Some(8000),
                    true,
                    "symfony server:start --no-tls --allow-http --port=8000"
                ),
                // backend/compose.yaml builds it: not started twice.
                row("chat-api", "Go", Some(8080), false, "go run ."),
                row(
                    "backoffice",
                    "Next.js",
                    Some(3000),
                    true,
                    "pnpm run dev --port 3000"
                ),
                row(
                    "frontend",
                    "Next.js",
                    Some(3001),
                    true,
                    "pnpm run dev --port 3001"
                ),
            ]
        );
        let names: Vec<&str> = f.modules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["backend", "backoffice", "chat-api", "frontend"]);
        // A port from the settings is kept, and the others avoid it.
        let front = f.runnables.last().unwrap().id.clone();
        let ports = assign_ports(&f.runnables, |id| (id == front).then_some(3000));
        assert_eq!(ports[4..], [Some(3001), Some(3000)]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn workspaces_and_single_projects() {
        let (root, files) = project(
            "turbo",
            &[
                ("package.json", r#"{"scripts":{"dev":"turbo dev"}}"#),
                ("pnpm-lock.yaml", ""),
                ("apps/web/package.json", NEXT),
                (
                    "apps/docs/package.json",
                    r#"{"scripts":{"dev":"vite --port 4000"}}"#,
                ),
                (
                    "packages/ui/package.json",
                    r#"{"dependencies":{"react":"19"}}"#,
                ),
                ("packages/config/package.json", "{}"),
                ("tests/fixtures/x/package.json", NEXT),
            ],
        );
        let f = scan(&root, &files, &[]);
        let b = brief(&f);
        let picked: Vec<_> = b
            .iter()
            .map(|r| (r.0.as_str(), r.3, r.4.as_str()))
            .collect();
        let name = root.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            picked,
            [
                (name.as_str(), true, "pnpm run dev"),
                // The workspace's lock file decides; the script's port stays.
                ("apps/docs", false, "pnpm run dev"),
                ("apps/web", false, "pnpm run dev --port 3000"),
            ]
        );
        assert_eq!(b[1].2, Some(4000));
        // The library is there for its imports, the empty package is not.
        let names: Vec<&str> = f.modules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names[1..], ["apps/docs", "apps/web", "packages/ui"]);
        let _ = std::fs::remove_dir_all(&root);

        // Laravel with Vite assets: two things to run in one folder.
        let (root, files) = project(
            "laravel",
            &[
                ("artisan", ""),
                ("composer.json", "{}"),
                ("package.json", r#"{"scripts":{"dev":"vite"}}"#),
                ("packages/x/composer.json", "{}"),
            ],
        );
        let f = scan(&root, &files, &[]);
        let cmds: Vec<String> = brief(&f).into_iter().map(|r| r.4).collect();
        assert_eq!(
            cmds,
            [
                "php artisan serve --port=8000",
                "npm run dev -- --port 5173"
            ]
        );
        assert_ne!(f.runnables[0].id, f.runnables[1].id);
        assert_eq!(f.modules.len(), 1, "a path package belongs to the app");
        assert_eq!(
            missing_deps(&f.runnables[0], &root, "composer").as_deref(),
            Some("composer install")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn python_apps_and_ports() {
        let (root, files) = project(
            "py",
            &[
                ("a/manage.py", ""),
                ("b/requirements.txt", "fastapi==1\n"),
                ("b/main.py", "app = FastAPI()\n"),
                ("c/requirements.txt", "Flask\n"),
                ("c/app.py", ""),
                ("d/requirements.txt", "requests\n"),
            ],
        );
        let cmds: Vec<String> = brief(&scan(&root, &files, &[]))
            .into_iter()
            .map(|r| r.4)
            .collect();
        assert_eq!(
            cmds,
            [
                "python manage.py runserver 8000",
                "python -m uvicorn main:app --reload --port 8001",
                "python -m flask run --debug --port 5000",
            ]
        );
        assert_eq!(port_in("next dev -p 3005"), Some(3005));
        assert_eq!(port_in("PORT=81 node x"), Some(81));
        assert_eq!(dockerfile_port("EXPOSE 80\nEXPOSE 9000/tcp"), Some(9000));
        assert!(php_env(&root, "php").is_none());
        std::fs::create_dir_all(root.join(".php")).unwrap();
        std::fs::write(root.join(".php/x.ini"), "").unwrap();
        assert!(
            php_env(&root, "php")
                .unwrap()
                .1
                .to_string_lossy()
                .ends_with(".php")
        );

        // A PHP without php.ini is told where its own extensions are.
        std::fs::create_dir_all(root.join("php84/ext")).unwrap();
        let exe = root.join("php84").join("php.exe");
        let dir = ext_dir_ini(&exe);
        assert_eq!(dir.is_some(), cfg!(windows));
        if let Some(d) = dir {
            let ini = read(&d.join("extension_dir.ini"));
            assert!(ini.contains("php84\\ext"), "{ini}");
            std::fs::write(root.join("php84/php.ini"), "").unwrap();
            assert!(ext_dir_ini(&exe).is_none());
            let _ = std::fs::remove_dir_all(d);
        }

        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        assert!(port_open(p));
        drop(l);
        assert!(!port_open(p));
        let _ = std::fs::remove_dir_all(&root);
    }
}
