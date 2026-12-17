//! Routes of frameworks defined by plugins: regexes over source files or
//! over a command's output, turned into a framework-neutral route list
//! (shown in the framework view, exported as Postman / OpenAPI / .http /
//! Markdown).

use std::path::{Path, PathBuf};
use std::process::Command;

use phorge_config::{FrameworkDef, RouteField, RouteSource};
use regex::{Captures, Regex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRoute {
    /// `GET`, `POST`… or several joined by `|`; `ANY` for all.
    pub method: String,
    /// Starts with `/`; parameters written `{name}`.
    pub path: String,
    pub name: String,
    pub handler: String,
    /// Where the route is declared (source scans only).
    pub file: Option<PathBuf>,
    pub line: usize,
}

/// Express / Gin `:id`, Rocket / Flask `<id>`, `<int:id>`, Axum `{id}`,
/// `*rest` → `{id}`… so every route writes parameters the same way.
pub fn normalize_params(path: &str) -> String {
    let segs: Vec<String> = path
        .split('/')
        .map(|s| {
            if let Some(name) = s.strip_prefix(':') {
                format!("{{{}}}", name.trim_end_matches('?'))
            } else if let Some(name) = s.strip_prefix('*').filter(|n| !n.is_empty()) {
                format!("{{{name}}}")
            } else if s.starts_with('<') && s.ends_with('>') {
                let inner = s.trim_matches(['<', '>']);
                let name = inner.rsplit(':').next().unwrap_or(inner);
                format!("{{{}}}", name.trim_end_matches(".."))
            } else {
                s.to_owned()
            }
        })
        .collect();
    let joined = segs.join("/");
    if joined.starts_with('/') {
        joined
    } else {
        format!("/{joined}")
    }
}

fn join(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim().trim_end_matches('/');
    let path = path.trim();
    if prefix.is_empty() {
        return path.to_owned();
    }
    let rest = path.trim_start_matches('/');
    if rest.is_empty() {
        return prefix.to_owned();
    }
    format!("{prefix}/{rest}")
}

fn group<'t>(c: &Captures<'t>, i: usize) -> &'t str {
    if i == 0 {
        return "";
    }
    c.get(i).map_or("", |m| m.as_str())
}

/// The handler from a captured argument list: middlewares come first, so
/// `Auth, h.Show` gives `h.Show`; an inline `func(...)` is named so.
fn handler_of(args: &str) -> String {
    let mut last = args.rsplit(',').next().unwrap_or("").trim();
    // The call's own closing parenthesis may be caught too.
    while last.ends_with(')') && last.matches(')').count() > last.matches('(').count() {
        last = &last[..last.len() - 1];
    }
    if last == "func" || last.starts_with("func(") {
        "(inline func)".to_owned()
    } else {
        last.to_owned()
    }
}

/// Routes matched by `src` in `text`; `file` is where the text came from.
pub fn extract(text: &str, src: &RouteSource, re: &Regex, file: Option<&Path>) -> Vec<PluginRoute> {
    let mut out = Vec::new();
    // Variable -> full prefix, from the group declarations of this text.
    let mut prefixes: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    if !src.group.trim().is_empty()
        && let Ok(g) = Regex::new(&format!("(?m){}", src.group))
    {
        for c in g.captures_iter(text) {
            let (var, parent, prefix) = (group(&c, 1), group(&c, 2), group(&c, 3));
            let base = prefixes.get(parent).cloned().unwrap_or_default();
            prefixes.insert(var, join(&base, prefix));
        }
    }
    for c in re.captures_iter(text) {
        let group_prefix = prefixes
            .get(group(&c, src.receiver))
            .cloned()
            .unwrap_or_default();
        let raw_path = group(&c, src.path);
        if raw_path.is_empty() && src.prefix.is_empty() && group_prefix.is_empty() {
            continue;
        }
        let method = match &src.method {
            RouteField::Group(i) => group(&c, *i).to_owned(),
            RouteField::Text(t) => t.clone(),
        };
        let method = match method.trim().to_uppercase().as_str() {
            "" | "ANY" | "ALL" | "HANDLE" | "HANDLEFUNC" | "ROUTE" | "USE" => "ANY".to_owned(),
            m => m.to_owned(),
        };
        let start = c.get(0).map_or(0, |m| m.start());
        out.push(PluginRoute {
            method,
            path: normalize_params(&join(&join(&src.prefix, &group_prefix), raw_path)),
            name: group(&c, src.name).trim().to_owned(),
            handler: handler_of(group(&c, src.handler)),
            file: file.map(Path::to_path_buf),
            line: text[..start].matches('\n').count() + 1,
        });
    }
    out
}

fn shell(line: &str, cwd: &Path) -> Command {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(line);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(line);
        c
    };
    c.current_dir(cwd);
    crate::tasks::no_window(&mut c);
    c
}

/// Every route a framework definition finds in the project. `files` is
/// the project's file list (already filtered by .gitignore). Blocking.
pub fn collect(
    root: &Path,
    files: &[PathBuf],
    def: &FrameworkDef,
) -> Result<Vec<PluginRoute>, String> {
    let mut all = Vec::new();
    let mut errors = Vec::new();
    for src in &def.routes {
        // (?m): ^ and $ match at line starts / ends, handy for command output.
        let re = match Regex::new(&format!("(?m){}", src.pattern)) {
            Ok(r) => r,
            Err(e) => {
                errors.push(format!("bad route pattern: {e}"));
                continue;
            }
        };
        if !src.run.trim().is_empty() {
            match shell(&src.run, root).output() {
                Ok(o) if o.status.success() => {
                    all.extend(extract(&String::from_utf8_lossy(&o.stdout), src, &re, None));
                }
                Ok(o) => errors.push(format!(
                    "`{}` failed: {}",
                    src.run,
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("no output")
                )),
                Err(e) => errors.push(format!("cannot run `{}`: {e}", src.run)),
            }
        } else {
            for f in files {
                let name = f
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                if !phorge_config::glob_match(&src.files, &name) {
                    continue;
                }
                if std::fs::metadata(f).is_ok_and(|m| m.len() > 2_000_000) {
                    continue;
                }
                if let Ok(text) = std::fs::read_to_string(f) {
                    all.extend(extract(&text, src, &re, Some(f)));
                }
            }
        }
    }
    if all.is_empty() && !errors.is_empty() {
        return Err(errors.join("; "));
    }
    all.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));
    all.dedup_by(|a, b| a.path == b.path && a.method == b.method && a.handler == b.handler);
    Ok(all)
}

/// For the exporters: the handler, else `file:line`.
pub fn to_api(routes: &[PluginRoute], root: &Path) -> Vec<crate::framework::Route> {
    routes
        .iter()
        .map(|r| crate::framework::Route {
            method: r.method.clone(),
            uri: r.path.clone(),
            name: r.name.clone(),
            action: if r.handler.is_empty() {
                r.file
                    .as_ref()
                    .map(|f| {
                        let rel = f.strip_prefix(root).unwrap_or(f);
                        format!(
                            "{}:{}",
                            rel.display().to_string().replace('\\', "/"),
                            r.line
                        )
                    })
                    .unwrap_or_default()
            } else {
                r.handler.clone()
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(toml_src: &str) -> (RouteSource, Regex) {
        let s: RouteSource = toml::from_str(toml_src).unwrap();
        let re = Regex::new(&format!("(?m){}", s.pattern)).unwrap();
        (s, re)
    }

    fn brief(r: &[PluginRoute]) -> Vec<String> {
        r.iter()
            .map(|r| format!("{} {} {} @{}", r.method, r.path, r.handler, r.line))
            .collect()
    }

    #[test]
    fn params_are_normalised() {
        assert_eq!(
            normalize_params("/users/:id/posts/:post?"),
            "/users/{id}/posts/{post}"
        );
        assert_eq!(
            normalize_params("/hello/<name>/<int:age>"),
            "/hello/{name}/{age}"
        );
        assert_eq!(normalize_params("files/*path"), "/files/{path}");
        assert_eq!(normalize_params("/items/{id}"), "/items/{id}");
        assert_eq!(join("/api/", "/v1/x"), "/api/v1/x");
    }

    #[test]
    fn gin_style_calls() {
        let (s, re) = src(r#"files = "*.go"
pattern = '\.(GET|POST|PUT|PATCH|DELETE|Any)\(\s*"([^"]*)"\s*,\s*([\w.]+)'
method = 1
path = 2
handler = 3"#);
        let code = "r := gin.Default()\nr.GET(\"/users/:id\", handlers.ShowUser)\napi.POST(\"/users\", handlers.Create)\nr.Any(\"/ping\", ping)\n";
        assert_eq!(
            brief(&extract(code, &s, &re, None)),
            [
                "GET /users/{id} handlers.ShowUser @2",
                "POST /users handlers.Create @3",
                "ANY /ping ping @4"
            ]
        );
    }

    #[test]
    fn attributes_and_fixed_methods() {
        // Actix / Rocket: #[get("/path")] above the handler.
        let (s, re) = src(r#"files = "*.rs"
pattern = '#\[(?:actix_web::|rocket::)?(get|post|put|patch|delete)\("([^"]*)"[^\]]*\]\s*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)'
method = 1
path = 2
handler = 3"#);
        let code = "#[get(\"/hello/<name>\")]\nfn hello(name: &str) {}\n\n#[actix_web::post(\"/items\")]\npub async fn create() {}\n";
        assert_eq!(
            brief(&extract(code, &s, &re, None)),
            ["GET /hello/{name} hello @1", "POST /items create @4"]
        );
        // Axum: .route("/path", get(h).post(h2)) — method from the call.
        let (s, re) = src(r#"files = "*.rs"
pattern = '\.route\(\s*"([^"]*)"\s*,\s*(get|post|put|patch|delete|any)\(\s*([\w:]+)'
method = 2
path = 1
handler = 3
prefix = "/api""#);
        assert_eq!(
            brief(&extract(
                "Router::new()\n  .route(\"/users/{id}\", get(show))",
                &s,
                &re,
                None
            )),
            ["GET /api/users/{id} show @2"]
        );
    }

    #[test]
    fn command_output_lines() {
        // `bin/rails routes`: name, verb, path(.:format), controller#action.
        let (s, re) = src(r#"run = "bin/rails routes"
pattern = '^\s*(\w*)\s+(GET|POST|PUT|PATCH|DELETE)\s+(\S+?)(?:\(\.:format\))?\s+(\S+#\S+)'
method = 2
path = 3
name = 1
handler = 4"#);
        let out = "   Prefix Verb   URI Pattern               Controller#Action\n    users GET    /users(.:format)          users#index\n          POST   /users(.:format)          users#create\n     user GET    /users/:id(.:format)      users#show\n";
        let r = extract(out, &s, &re, None);
        assert_eq!(
            brief(&r),
            [
                "GET /users users#index @2",
                "POST /users users#create @3",
                "GET /users/{id} users#show @4"
            ]
        );
        assert_eq!(r[0].name, "users");
        let api = crate::api_export::from_framework(&to_api(&r, Path::new("/")), false);
        assert_eq!(api.len(), 3);
        assert_eq!(api[2].params(), ["id"]);
    }

    #[test]
    fn collects_from_files_and_reports_bad_patterns() {
        let root = std::env::temp_dir().join(format!("phorge-proutes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("main.go"),
            "e.GET(\"/b\", b)\ne.GET(\"/a\", a)\ne.GET(\"/a\", a)\n",
        )
        .unwrap();
        std::fs::write(root.join("notes.txt"), "e.GET(\"/z\", z)\n").unwrap();
        let def: FrameworkDef = toml::from_str(
            r#"name = "Echo"
[[routes]]
files = "*.go"
pattern = '\.(GET)\("([^"]*)",\s*(\w+)'
method = 1
path = 2
handler = 3"#,
        )
        .unwrap();
        let files = vec![root.join("main.go"), root.join("notes.txt")];
        let r = collect(&root, &files, &def).unwrap();
        assert_eq!(
            brief(&r),
            ["GET /a a @2", "GET /b b @1"],
            "sorted, deduplicated, *.go only"
        );
        let api = to_api(&r, &root);
        assert_eq!(api[0].action, "a");
        let bad: FrameworkDef =
            toml::from_str("name = \"X\"\n[[routes]]\nfiles = \"*.go\"\npattern = \"(\"\npath = 1")
                .unwrap();
        assert!(
            collect(&root, &files, &bad)
                .unwrap_err()
                .contains("bad route pattern")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Every route rule shipped with Phorge compiles and finds the routes
    /// of a typical file of its framework.
    #[test]
    fn shipped_route_rules() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut plugins = phorge_config::load_plugins(&base.join("plugins")).0;
        plugins.extend(phorge_config::load_plugins(&base.join("community/plugins")).0);
        let samples: &[(&str, &str, &[&str])] = &[
            (
                "Gin",
                "r.GET(\"/users/:id\", h.Show)\nr.POST(\"/users\", mw.Auth(), middleware.Validate, h.Create)",
                &["GET /users/{id} h.Show @1", "POST /users h.Create @2"],
            ),
            (
                "Echo",
                "e.DELETE(\"/users/:id\", deleteUser)",
                &["DELETE /users/{id} deleteUser @1"],
            ),
            (
                "Fiber",
                "app.Get(\"/api/list\", list)\napp.Post(\"/api/item\", add)",
                &["GET /api/list list @1", "POST /api/item add @2"],
            ),
            ("Chi", "r.Get(\"/{id}\", get)", &["GET /{id} get @1"]),
            (
                "Gorilla Mux",
                "r.HandleFunc(\"/items/{id}\", getItem).Methods(\"GET\")\nr.HandleFunc(\"/health\", health)",
                &["GET /items/{id} getItem @1", "ANY /health health @2"],
            ),
            (
                "Beego",
                "web.Router(\"/user\", &controllers.UserController{})",
                &["ANY /user controllers.UserController @1"],
            ),
            (
                "Buffalo",
                "app.GET(\"/\", HomeHandler)",
                &["GET / HomeHandler @1"],
            ),
            (
                "Axum",
                "Router::new()\n    .route(\"/users/{id}\", get(show).delete(remove))",
                &["GET /users/{id} show @2"],
            ),
            (
                "Actix Web",
                "#[get(\"/items/{id}\")]\nasync fn item() {}\nApp::new().route(\"/items\", web::post().to(create))",
                &["GET /items/{id} item @1", "POST /items create @3"],
            ),
            (
                "Rocket",
                "#[post(\"/hello/<name>\", data = \"<input>\")]\nfn hello() {}",
                &["POST /hello/{name} hello @1"],
            ),
            (
                "Rails",
                "  users GET  /users(.:format)  users#index\n",
                &["GET /users users#index @1"],
            ),
            (
                "CakePHP",
                "| Route name | URI template | Plugin | Prefix | Controller | Action | Method(s) |\n| articles:index | /articles | | | Articles | index | GET |\n",
                &["GET /articles  @2"],
            ),
        ];
        let mut seen = 0;
        for p in &plugins {
            for def in &p.manifest.frameworks {
                let Some((_, text, want)) = samples.iter().find(|(n, _, _)| *n == def.name) else {
                    continue;
                };
                let mut got: Vec<PluginRoute> = Vec::new();
                for src in &def.routes {
                    let re = Regex::new(&format!("(?m){}", src.pattern))
                        .unwrap_or_else(|e| panic!("{}: {e}", def.name));
                    got.extend(extract(text, src, &re, None));
                }
                got.sort_by_key(|r| r.line);
                assert_eq!(brief(&got), *want, "{}", def.name);
                seen += 1;
            }
        }
        assert!(
            seen >= samples.len(),
            "every sample matched a rule ({seen})"
        );
    }

    #[test]
    fn gin_groups_and_inline_handlers() {
        let def = phorge_config::load_plugins(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins"),
        )
        .0
        .into_iter()
        .find(|p| p.key == "go-web")
        .unwrap();
        let gin = def
            .manifest
            .frameworks
            .iter()
            .find(|f| f.name == "Gin")
            .unwrap();
        let code = "func main() {\n\tr := gin.Default()\n\tr.GET(\"/ping\", func(c *gin.Context) {})\n\tapi := r.Group(\"/api\")\n\tv1 := api.Group(\"/v1\")\n\t{\n\t\tv1.GET(\"/users/:id\", handlers.GetUser)\n\t\tv1.POST(\"\", handlers.Create)\n\t}\n}\n";
        let mut got = Vec::new();
        for src in &gin.routes {
            let re = Regex::new(&format!("(?m){}", src.pattern)).unwrap();
            got.extend(extract(code, src, &re, None));
        }
        assert_eq!(
            brief(&got),
            [
                "GET /ping (inline func) @3",
                "GET /api/v1/users/{id} handlers.GetUser @7",
                "POST /api/v1 handlers.Create @8"
            ]
        );
    }
}
