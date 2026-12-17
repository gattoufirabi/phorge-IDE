//! Exports a project's HTTP routes (Laravel, Symfony, Next.js) as a Postman
//! collection, an OpenAPI 3 document (JSON or YAML) or a `.http` requests
//! file (JetBrains / VS Code REST Client format).

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};

/// One endpoint, framework-neutral. `path` starts with `/` and writes
/// parameters as `{name}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRoute {
    pub method: String,
    pub path: String,
    pub name: String,
    /// The controller action or file, for documentation.
    pub source: String,
}

impl ApiRoute {
    /// Path parameters, anywhere in the path (`/books.{_format}` too).
    pub fn params(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = self.path.as_str();
        while let Some(start) = rest.find('{') {
            let Some(len) = rest[start..].find('}') else {
                break;
            };
            let name = &rest[start + 1..start + len];
            if !name.is_empty() && !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
            }
            rest = &rest[start + len + 1..];
        }
        out
    }

    /// The folder / tag: the first segment after an `api` prefix.
    pub fn group(&self) -> String {
        let segs: Vec<&str> = self
            .path
            .split('/')
            .filter(|s| !s.is_empty() && !s.starts_with('{'))
            .collect();
        let segs = if segs.first() == Some(&"api") {
            &segs[1..]
        } else {
            &segs[..]
        };
        // Skip a version segment (v1, v2…).
        let first = segs.iter().find(|s| {
            !(s.len() <= 3 && s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit()))
        });
        first.map_or_else(|| "root".to_owned(), |s| (*s).to_owned())
    }

    fn title(&self) -> String {
        if self.name.is_empty() {
            format!("{} {}", self.method, self.path)
        } else {
            self.name.clone()
        }
    }

    fn has_body(&self) -> bool {
        matches!(self.method.as_str(), "POST" | "PUT" | "PATCH")
    }
}

/// `GET|HEAD` -> [GET]; `ANY` or nothing -> [GET].
fn methods(spec: &str) -> Vec<String> {
    let mut m: Vec<String> = spec
        .split(['|', ','])
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty() && s != "HEAD" && s != "ANY")
        .collect();
    if m.is_empty() {
        m.push("GET".into());
    }
    m
}

fn normalize_path(uri: &str) -> String {
    let segs: Vec<String> = uri
        .trim()
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            // Next `[slug]`, `[...slug]`, `[[...slug]]`; Laravel `{id?}`,
            // Symfony `{id<\d+>}`, `{id:\d+}`, `{._format}` anywhere in a segment.
            if s.contains('{') {
                clean_braces(s)
            } else if s.starts_with('[') && s.ends_with(']') {
                format!(
                    "{{{}}}",
                    s.trim_matches(['[', ']']).trim_start_matches("...")
                )
            } else {
                s.to_owned()
            }
        })
        .collect();
    format!("/{}", segs.join("/"))
}

/// `{name?}`, `{name<req>}`, `{name:req}`, `{.name}` -> `{name}`, wherever
/// they are in the segment.
fn clean_braces(seg: &str) -> String {
    let mut out = String::new();
    let mut rest = seg;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        // The closing brace of this parameter (requirements may nest braces: `\d{4}`).
        let mut depth = 0;
        let mut end = None;
        for (i, c) in rest[start..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &rest[start + 1..end];
        let name: String = inner
            .trim_start_matches('.')
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if inner.starts_with('.') {
            out.push('.');
        }
        out.push_str(&format!("{{{name}}}"));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Laravel / Symfony routes; `only_api` keeps paths under `/api`.
pub fn from_framework(routes: &[crate::framework::Route], only_api: bool) -> Vec<ApiRoute> {
    let mut out = Vec::new();
    for r in routes {
        let path = normalize_path(&r.uri);
        if only_api && !(path == "/api" || path.starts_with("/api/")) {
            continue;
        }
        // Framework internals (debug toolbar, profiler, health checks).
        if path.starts_with("/_") {
            continue;
        }
        for m in methods(&r.method) {
            out.push(ApiRoute {
                method: m,
                path: path.clone(),
                name: r.name.clone(),
                source: r.action.clone(),
            });
        }
    }
    out
}

/// Next.js route handlers / API routes.
pub fn from_next(routes: &[crate::js::NextRoute], root: &Path) -> Vec<ApiRoute> {
    let mut out = Vec::new();
    for r in routes {
        let crate::js::RouteKind::Api(ms) = &r.kind else {
            continue;
        };
        let path = normalize_path(&r.url);
        let source = r
            .file
            .strip_prefix(root)
            .unwrap_or(&r.file)
            .display()
            .to_string()
            .replace('\\', "/");
        let ms = if ms.is_empty() {
            vec!["GET".to_owned()]
        } else {
            ms.clone()
        };
        for m in ms {
            out.push(ApiRoute {
                method: m,
                path: path.clone(),
                name: String::new(),
                source: source.clone(),
            });
        }
    }
    out
}

fn by_group(routes: &[ApiRoute]) -> BTreeMap<String, Vec<&ApiRoute>> {
    let mut g: BTreeMap<String, Vec<&ApiRoute>> = BTreeMap::new();
    for r in routes {
        g.entry(r.group()).or_default().push(r);
    }
    g
}

/// A Postman collection (v2.1), one folder per resource, with a `baseUrl`
/// variable and `:param` path variables.
pub fn postman(name: &str, base_url: &str, routes: &[ApiRoute]) -> Value {
    let folders: Vec<Value> = by_group(routes)
        .into_iter()
        .map(|(group, rs)| {
            let items: Vec<Value> = rs
                .iter()
                .map(|r| {
                    let segs: Vec<String> = r
                        .path
                        .split('/')
                        .filter(|s| !s.is_empty())
                        .map(|s| match s.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
                            // A whole segment is a Postman path variable…
                            Some(p) if !p.contains(['{', '}']) => format!(":{p}"),
                            // …one inside a segment a {{variable}}.
                            _ => s.replace('{', "{{").replace('}', "}}"),
                        })
                        .collect();
                    let mut request = json!({
                        "method": r.method,
                        "header": [{ "key": "Accept", "value": "application/json" }],
                        "url": {
                            "raw": format!("{{{{baseUrl}}}}/{}", segs.join("/")),
                            "host": ["{{baseUrl}}"],
                            "path": segs,
                            "variable": r.params().iter().map(|p| json!({ "key": p, "value": "" })).collect::<Vec<_>>(),
                        },
                        "description": r.source,
                    });
                    if r.has_body() {
                        request["header"].as_array_mut().into_iter().for_each(|h| h.push(json!({ "key": "Content-Type", "value": "application/json" })));
                        request["body"] = json!({ "mode": "raw", "raw": "{\n  \n}", "options": { "raw": { "language": "json" } } });
                    }
                    json!({ "name": r.title(), "request": request })
                })
                .collect();
            json!({ "name": group, "item": items })
        })
        .collect();
    json!({
        "info": {
            "name": name,
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json",
        },
        "variable": [{ "key": "baseUrl", "value": base_url }],
        "item": folders,
    })
}

/// An OpenAPI 3.0 document: paths, path parameters, tags per resource,
/// JSON request bodies for POST / PUT / PATCH.
pub fn openapi(title: &str, base_url: &str, routes: &[ApiRoute]) -> Value {
    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut ids = std::collections::HashSet::new();
    for r in routes {
        let mut op = Map::new();
        op.insert("summary".into(), json!(r.title()));
        if !r.source.is_empty() {
            op.insert("description".into(), json!(r.source));
        }
        // operationId: the route name, else method + path; unique.
        let base = if r.name.is_empty() {
            format!(
                "{}{}",
                r.method.to_lowercase(),
                r.path.replace(['/', '{', '}', '-', '.'], "_")
            )
        } else {
            r.name.replace(['.', '-', ' '], "_")
        };
        let mut id = base.clone();
        let mut n = 2;
        while !ids.insert(id.clone()) {
            id = format!("{base}_{n}");
            n += 1;
        }
        op.insert("operationId".into(), json!(id));
        op.insert("tags".into(), json!([r.group()]));
        let params: Vec<Value> = r
            .params()
            .iter()
            .map(|p| json!({ "name": p, "in": "path", "required": true, "schema": { "type": "string" } }))
            .collect();
        if !params.is_empty() {
            op.insert("parameters".into(), Value::Array(params));
        }
        if r.has_body() {
            op.insert(
                "requestBody".into(),
                json!({ "content": { "application/json": { "schema": { "type": "object" } } } }),
            );
        }
        op.insert(
            "responses".into(),
            json!({ "200": { "description": "OK" } }),
        );
        paths
            .entry(r.path.clone())
            .or_default()
            .insert(r.method.to_lowercase(), Value::Object(op));
    }
    json!({
        "openapi": "3.0.3",
        "info": { "title": title, "version": "1.0.0" },
        "servers": [{ "url": base_url }],
        "paths": paths,
    })
}

/// A Markdown API reference: one table per resource.
pub fn markdown(title: &str, base_url: &str, routes: &[ApiRoute]) -> String {
    let mut out = format!(
        "# {title} API\n\nBase URL: `{base_url}` · {} endpoints\n",
        routes.len()
    );
    for (group, rs) in by_group(routes) {
        out.push_str(&format!(
            "\n## {group}\n\n| Method | Path | Parameters | Handler |\n|---|---|---|---|\n"
        ));
        for r in rs {
            let params = r
                .params()
                .iter()
                .map(|p| format!("`{p}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let handler = if r.source.is_empty() {
                String::new()
            } else {
                format!("`{}`", r.source.replace('|', "\\|"))
            };
            out.push_str(&format!(
                "| {} | `{}` | {params} | {handler} |\n",
                r.method, r.path
            ));
        }
    }
    out
}

/// A `.http` requests file (JetBrains HTTP client, VS Code REST Client).
pub fn http_file(base_url: &str, routes: &[ApiRoute]) -> String {
    let mut out = format!("@baseUrl = {base_url}\n");
    for r in routes {
        let path = r.params().iter().fold(r.path.clone(), |p, name| {
            p.replace(&format!("{{{name}}}"), &format!("{{{{{name}}}}}"))
        });
        out.push_str(&format!(
            "\n### {}\n{} {{{{baseUrl}}}}{path}\nAccept: application/json\n",
            r.title(),
            r.method
        ));
        if r.has_body() {
            out.push_str("Content-Type: application/json\n\n{\n  \n}\n");
        }
    }
    out
}

/// YAML for a JSON value (enough for OpenAPI: maps, lists, scalars).
pub fn to_yaml(v: &Value) -> String {
    fn scalar(v: &Value) -> String {
        match v {
            Value::String(s) => {
                let plain = !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || "_-./ ".contains(c))
                    && !s.starts_with([' ', '-', '.'])
                    && !s.ends_with(' ')
                    && !matches!(
                        s.to_lowercase().as_str(),
                        "true" | "false" | "null" | "yes" | "no" | "on" | "off"
                    )
                    // Numbers, dates, 0x1F, 1_000, y / n: YAML 1.1 would not
                    // read these as strings.
                    && !s.starts_with(|c: char| c.is_ascii_digit() || c == '+')
                    && !matches!(s.to_lowercase().as_str(), "y" | "n" | "~");
                if plain {
                    s.clone()
                } else {
                    serde_json::to_string(s).unwrap_or_default()
                }
            }
            Value::Null => "null".into(),
            other => other.to_string(),
        }
    }
    fn key(k: &str) -> String {
        scalar(&Value::String(k.to_owned()))
    }
    fn go(v: &Value, indent: usize, out: &mut String) {
        let pad = " ".repeat(indent);
        match v {
            Value::Object(m) if m.is_empty() => out.push_str(" {}\n"),
            Value::Array(a) if a.is_empty() => out.push_str(" []\n"),
            Value::Object(m) => {
                out.push('\n');
                for (k, val) in m {
                    out.push_str(&format!("{pad}{}:", key(k)));
                    match val {
                        Value::Object(_) | Value::Array(_) => go(val, indent + 2, out),
                        _ => out.push_str(&format!(" {}\n", scalar(val))),
                    }
                }
            }
            Value::Array(a) => {
                out.push('\n');
                for item in a {
                    match item {
                        Value::Object(m) if !m.is_empty() => {
                            // First key on the dash line, the rest aligned under it.
                            let mut sub = String::new();
                            go(item, indent + 2, &mut sub);
                            let body = sub.trim_start_matches('\n');
                            out.push_str(&format!("{pad}- {}", body.trim_start()));
                        }
                        Value::Array(_) => {
                            out.push_str(&format!("{pad}-"));
                            go(item, indent + 2, out);
                        }
                        _ => out.push_str(&format!("{pad}- {}\n", scalar(item))),
                    }
                }
            }
            _ => out.push_str(&format!(" {}\n", scalar(v))),
        }
    }
    let mut out = String::new();
    go(v, 0, &mut out);
    out.trim_start_matches('\n').to_owned()
}

/// The URL a project's server usually runs on.
pub fn base_url(root: &Path, next: bool) -> String {
    if next {
        return "http://localhost:3000".into();
    }
    std::fs::read_to_string(root.join(".env"))
        .ok()
        .and_then(|env| {
            env.lines()
                .find_map(|l| l.strip_prefix("APP_URL="))
                .map(|v| v.trim().trim_matches('"').trim_end_matches('/').to_owned())
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "http://localhost:8000".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framework::Route;

    fn routes() -> Vec<ApiRoute> {
        let raw = [
            (
                "GET|HEAD",
                "api/v1/users",
                "users.index",
                "App\\Http\\Controllers\\UserController@index",
            ),
            (
                "POST",
                "api/v1/users",
                "users.store",
                "App\\Http\\Controllers\\UserController@store",
            ),
            (
                "PUT|PATCH",
                "api/v1/users/{user}",
                "users.update",
                "App\\Http\\Controllers\\UserController@update",
            ),
            ("GET|HEAD", "api/posts/{post?}", "", "Closure"),
            ("GET|HEAD", "/", "home", "Closure"),
            ("GET", "/_debugbar/open", "", ""),
        ];
        let rs: Vec<Route> = raw
            .iter()
            .map(|(m, u, n, a)| Route {
                method: (*m).into(),
                uri: (*u).into(),
                name: (*n).into(),
                action: (*a).into(),
            })
            .collect();
        from_framework(&rs, true)
    }

    #[test]
    fn routes_are_normalised() {
        let r = routes();
        let got: Vec<(&str, &str)> = r
            .iter()
            .map(|r| (r.method.as_str(), r.path.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("GET", "/api/v1/users"),
                ("POST", "/api/v1/users"),
                ("PUT", "/api/v1/users/{user}"),
                ("PATCH", "/api/v1/users/{user}"),
                ("GET", "/api/posts/{post}"),
            ]
        );
        assert_eq!(r[2].params(), ["user"]);
        assert_eq!(r[0].group(), "users");
        assert_eq!(r[4].group(), "posts");
        assert_eq!(normalize_path("blog/[...slug]"), "/blog/{slug}");
        assert_eq!(normalize_path("/x/{id:\\d+}"), "/x/{id}");
        assert_eq!(
            normalize_path("/api/books.{_format}"),
            "/api/books.{_format}"
        );
        assert_eq!(
            normalize_path("/api/books/{id}{._format}"),
            "/api/books/{id}.{_format}"
        );
        assert_eq!(normalize_path("/y/{year<\\d{4}>}"), "/y/{year}");
        let r = ApiRoute {
            method: "GET".into(),
            path: "/api/books/{id}.{_format}".into(),
            name: String::new(),
            source: String::new(),
        };
        assert_eq!(r.params(), ["id", "_format"]);
        let pm = postman("x", "http://x", &[r]);
        assert_eq!(
            pm["item"][0]["item"][0]["request"]["url"]["raw"],
            "{{baseUrl}}/api/books/{{id}}.{{_format}}"
        );
        assert_eq!(
            to_yaml(&json!({"a": "2024-01-01", "b": "0x1F", "c": "y", "d": "v1"})),
            "a: \"2024-01-01\"\nb: \"0x1F\"\nc: \"y\"\nd: v1\n"
        );
    }

    #[test]
    fn postman_openapi_and_http() {
        let r = routes();
        let pm = postman("Demo", "http://localhost", &r);
        assert_eq!(pm["item"].as_array().unwrap().len(), 2);
        let users = &pm["item"][1];
        assert_eq!(users["name"], "users");
        assert_eq!(
            users["item"][2]["request"]["url"]["raw"],
            "{{baseUrl}}/api/v1/users/:user"
        );
        assert_eq!(users["item"][1]["request"]["body"]["mode"], "raw");

        let doc = openapi("Demo", "http://localhost", &r);
        let op = &doc["paths"]["/api/v1/users/{user}"]["put"];
        assert_eq!(op["operationId"], "users_update");
        assert_eq!(op["parameters"][0]["name"], "user");
        // PUT and PATCH share the route name: the ids stay unique.
        assert_eq!(
            doc["paths"]["/api/v1/users/{user}"]["patch"]["operationId"],
            "users_update_2"
        );
        assert_eq!(
            doc["paths"]["/api/posts/{post}"]["get"]["operationId"],
            "get_api_posts__post_"
        );

        let http = http_file("http://localhost", &r);
        assert!(http.starts_with("@baseUrl = http://localhost\n"));
        assert!(http.contains("### users.update\nPUT {{baseUrl}}/api/v1/users/{{user}}\n"));

        let yaml = to_yaml(&doc);
        // Version numbers start with a digit: quoted, so YAML keeps them strings.
        assert!(yaml.contains("openapi: \"3.0.3\"\n"), "{yaml}");
        assert!(yaml.contains("info:\n  title: Demo\n"), "{yaml}");
        assert!(yaml.contains("  \"/api/v1/users/{user}\":\n"), "{yaml}");
        assert!(
            yaml.contains("        - in: path\n          name: user\n"),
            "{yaml}"
        );
        assert!(
            yaml.contains("servers:\n  - url: \"http://localhost\"\n"),
            "{yaml}"
        );
    }

    /// Writes real exports for checking by hand: PHORGE_LARAVEL (routes/*.php
    /// read statically) and PHORGE_NEXT (a Next.js project) into PHORGE_OUT.
    #[test]
    #[ignore = "needs real projects"]
    fn export_real_projects() {
        let out = std::path::PathBuf::from(std::env::var("PHORGE_OUT").unwrap());
        let laravel = std::path::PathBuf::from(std::env::var("PHORGE_LARAVEL").unwrap());
        let rs = from_framework(&crate::framework::scan_laravel_routes(&laravel), false);
        println!("laravel api endpoints: {}", rs.len());
        std::fs::write(
            out.join("l.postman.json"),
            postman("L", "http://x", &rs).to_string(),
        )
        .unwrap();
        std::fs::write(
            out.join("l.openapi.json"),
            openapi("L", "http://x", &rs).to_string(),
        )
        .unwrap();
        std::fs::write(
            out.join("l.openapi.yaml"),
            to_yaml(&openapi("L", "http://x", &rs)),
        )
        .unwrap();
        std::fs::write(out.join("l.http"), http_file("http://x", &rs)).unwrap();
        let root = std::path::PathBuf::from(std::env::var("PHORGE_NEXT").unwrap());
        let ns = from_next(&crate::js::next_routes(&root), &root);
        println!("next endpoints: {ns:?}");
        std::fs::write(
            out.join("n.openapi.json"),
            openapi("N", "http://x", &ns).to_string(),
        )
        .unwrap();
        std::fs::write(
            out.join("n.openapi.yaml"),
            to_yaml(&openapi("N", "http://x", &ns)),
        )
        .unwrap();
    }

    #[test]
    fn markdown_reference() {
        let r = vec![
            ApiRoute {
                method: "GET".into(),
                path: "/api/users/{id}".into(),
                name: String::new(),
                source: "UserController@show".into(),
            },
            ApiRoute {
                method: "POST".into(),
                path: "/api/users".into(),
                name: String::new(),
                source: String::new(),
            },
        ];
        let md = markdown("shop", "http://localhost", &r);
        assert!(md.starts_with("# shop API"));
        assert!(md.contains("## users"));
        assert!(md.contains("| GET | `/api/users/{id}` | `id` | `UserController@show` |"));
        assert!(md.contains("| POST | `/api/users` |  |  |"));
    }
}
