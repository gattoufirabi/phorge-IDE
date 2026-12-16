//! React and Next.js projects: detection, Next.js routes, npm scripts and
//! import resolution (relative paths and tsconfig / jsconfig aliases).

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsKind {
    React,
    Next,
}

impl JsKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::React => "React",
            Self::Next => "Next.js",
        }
    }
}

fn package_json(root: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(root.join("package.json")).ok()?).ok()
}

/// From `package.json` dependencies.
pub fn detect(root: &Path) -> Option<JsKind> {
    let pkg = package_json(root)?;
    let has = |name: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|k| pkg[k].get(name).is_some())
    };
    if has("next") {
        Some(JsKind::Next)
    } else if has("react") {
        Some(JsKind::React)
    } else {
        None
    }
}

/// `npm`, `pnpm`, `yarn` or `bun`, from the lock file.
pub fn package_manager(root: &Path) -> &'static str {
    if root.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if root.join("yarn.lock").is_file() {
        "yarn"
    } else if root.join("bun.lockb").is_file() || root.join("bun.lock").is_file() {
        "bun"
    } else {
        "npm"
    }
}

/// `package.json` scripts: (name, command).
pub fn scripts(root: &Path) -> Vec<(String, String)> {
    let Some(pkg) = package_json(root) else {
        return Vec::new();
    };
    pkg["scripts"]
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteKind {
    Page,
    /// A route handler / API route, with its exported methods.
    Api(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextRoute {
    pub url: String,
    pub kind: RouteKind,
    pub file: PathBuf,
    /// `app` or `pages`.
    pub router: &'static str,
}

const SCRIPT_EXTS: [&str; 4] = ["tsx", "jsx", "ts", "js"];

fn stem_ext(p: &Path) -> Option<(String, String)> {
    let stem = p.file_stem()?.to_string_lossy().into_owned();
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    SCRIPT_EXTS.contains(&ext.as_str()).then_some((stem, ext))
}

fn methods_in(file: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]
        .into_iter()
        .filter(|m| {
            text.contains(&format!("function {m}("))
                || text.contains(&format!("const {m} "))
                || text.contains(&format!("const {m}="))
        })
        .map(str::to_owned)
        .collect()
}

/// Pages and route handlers of the App Router (`app/`, `src/app/`) and the
/// Pages Router (`pages/`, `src/pages/`), sorted by URL.
pub fn next_routes(root: &Path) -> Vec<NextRoute> {
    let mut out = Vec::new();
    for base in ["app", "src/app"] {
        walk(&root.join(base), &mut |file, rel| {
            let Some((stem, _)) = stem_ext(file) else {
                return;
            };
            let kind = match stem.as_str() {
                "page" => RouteKind::Page,
                "route" => RouteKind::Api(methods_in(file)),
                _ => return,
            };
            // Route groups `(x)` don't appear in the URL; `@slot`s and
            // `_private` folders aren't routes.
            let mut segs = Vec::new();
            for s in rel.iter().take(rel.len().saturating_sub(1)) {
                if s.starts_with('_') || s.starts_with('@') {
                    return;
                }
                if !(s.starts_with('(') && s.ends_with(')')) {
                    segs.push(s.clone());
                }
            }
            out.push(NextRoute {
                url: format!("/{}", segs.join("/")),
                kind,
                file: file.to_path_buf(),
                router: "app",
            });
        });
    }
    for base in ["pages", "src/pages"] {
        walk(&root.join(base), &mut |file, rel| {
            let Some((stem, _)) = stem_ext(file) else {
                return;
            };
            if stem.starts_with('_') {
                return; // _app, _document, _error
            }
            let mut segs: Vec<String> = rel[..rel.len() - 1].to_vec();
            if stem != "index" {
                segs.push(stem);
            }
            let kind = if segs.first().is_some_and(|s| s == "api") {
                RouteKind::Api(Vec::new())
            } else {
                RouteKind::Page
            };
            out.push(NextRoute {
                url: format!("/{}", segs.join("/")),
                kind,
                file: file.to_path_buf(),
                router: "pages",
            });
        });
    }
    out.sort_by(|a, b| a.url.cmp(&b.url).then(a.router.cmp(b.router)));
    out
}

fn walk(dir: &Path, f: &mut dyn FnMut(&Path, &[String])) {
    fn go(dir: &Path, rel: &mut Vec<String>, depth: usize, f: &mut dyn FnMut(&Path, &[String])) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            rel.push(name.clone());
            if p.is_dir() {
                if depth < 12 && name != "node_modules" {
                    go(&p, rel, depth + 1, f);
                }
            } else {
                f(&p, rel);
            }
            rel.pop();
        }
    }
    go(dir, &mut Vec::new(), 0, f);
}

// ----- imports ---------------------------------------------------------------------

/// Removes `//` and `/* */` comments and trailing commas (tsconfig is JSONC).
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (b, mut i, mut in_str) = (text.as_bytes(), 0, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 1;
            } else if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
            out.push('"');
        } else if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if b[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < b.len() && !b[i..].starts_with(b"*/") {
                i += 1;
            }
            i += 2;
            continue;
        } else {
            out.push(c as char);
        }
        i += 1;
    }
    // Trailing commas before } or ].
    let mut cleaned = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    for (k, ch) in chars.iter().enumerate() {
        if *ch == ','
            && chars[k + 1..]
                .iter()
                .find(|c| !c.is_whitespace())
                .is_some_and(|n| *n == '}' || *n == ']')
        {
            continue;
        }
        cleaned.push(*ch);
    }
    cleaned
}

/// `compilerOptions.paths` aliases: (prefix, target dirs), e.g. ("@/", ["<root>/src/"]).
fn aliases(root: &Path) -> Vec<(String, Vec<PathBuf>)> {
    let Some(cfg) = ["tsconfig.json", "jsconfig.json"]
        .iter()
        .find_map(|f| std::fs::read_to_string(root.join(f)).ok())
        .and_then(|t| serde_json::from_str::<Value>(&strip_jsonc(&t)).ok())
    else {
        return Vec::new();
    };
    let opts = &cfg["compilerOptions"];
    let base = root.join(opts["baseUrl"].as_str().unwrap_or("."));
    opts["paths"]
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, v)| {
                    let targets = v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|t| t.as_str())
                        .map(|t| base.join(t.trim_end_matches('*')))
                        .collect();
                    (k.trim_end_matches('*').to_owned(), targets)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn with_extensions(base: &Path) -> Option<PathBuf> {
    if base.is_file() {
        return Some(base.to_path_buf());
    }
    let s = base.as_os_str().to_string_lossy();
    for ext in [
        "tsx", "ts", "jsx", "js", "mjs", "cjs", "d.ts", "css", "json",
    ] {
        let p = PathBuf::from(format!("{s}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    ["index.tsx", "index.ts", "index.jsx", "index.js"]
        .iter()
        .map(|i| base.join(i))
        .find(|p| p.is_file())
}

/// The file an import specifier points to (not packages in node_modules).
pub fn resolve_import(root: &Path, from: &Path, spec: &str) -> Option<PathBuf> {
    if spec.starts_with("./") || spec.starts_with("../") {
        return with_extensions(&from.parent()?.join(spec));
    }
    for (prefix, targets) in aliases(root) {
        if let Some(rest) = spec.strip_prefix(&prefix) {
            if let Some(p) = targets.iter().find_map(|t| with_extensions(&t.join(rest))) {
                return Some(p);
            }
        }
    }
    None
}

/// The import specifier under the caret: `from '…'`, `import '…'`,
/// `import('…')`, `require('…')`.
pub fn import_at(text: &str, byte: usize) -> Option<String> {
    let (lit, before) = crate::framework::literal_at(text, byte)?;
    let before = before.trim_end();
    ["from", "import", "import(", "require("]
        .iter()
        .any(|k| before.ends_with(k))
        .then(|| lit.to_owned())
}

/// A capitalised identifier under the caret (`<Button` or `Button`).
pub fn component_at(text: &str, byte: usize) -> Option<String> {
    let byte = byte.min(text.len());
    let is_id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let start = text[..byte]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_id(*c))
        .last()
        .map_or(byte, |(i, _)| i);
    let end = text[byte..]
        .char_indices()
        .find(|(_, c)| !is_id(*c))
        .map_or(text.len(), |(i, _)| byte + i);
    let word = &text[start..end];
    word.chars()
        .next()
        .is_some_and(char::is_uppercase)
        .then(|| word.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("phorge-js-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (p, text) in files {
            let path = root.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn next_project_routes_scripts_and_imports() {
        let root = project(&[
            (
                "package.json",
                r#"{"scripts":{"dev":"next dev","build":"next build"},"dependencies":{"next":"15","react":"19"}}"#,
            ),
            ("pnpm-lock.yaml", ""),
            (
                "tsconfig.json",
                "{\n  // aliases\n  \"compilerOptions\": {\n    \"paths\": { \"@/*\": [\"./src/*\"], },\n  },\n}",
            ),
            ("src/app/page.tsx", "export default function Home() {}"),
            ("src/app/layout.tsx", ""),
            ("src/app/(marketing)/about/page.tsx", ""),
            ("src/app/blog/[slug]/page.tsx", ""),
            (
                "src/app/api/posts/route.ts",
                "export async function GET() {}\nexport async function POST(r) {}",
            ),
            ("src/app/_lib/page.tsx", ""),
            ("src/components/Button.tsx", "export function Button() {}"),
            ("src/components/ui/index.ts", ""),
            ("pages/legacy.jsx", ""),
            ("pages/_app.jsx", ""),
            ("pages/api/hello.js", ""),
        ]);
        assert_eq!(detect(&root), Some(JsKind::Next));
        assert_eq!(package_manager(&root), "pnpm");
        assert_eq!(scripts(&root).len(), 2);
        let routes: Vec<(String, &str)> = next_routes(&root)
            .into_iter()
            .map(|r| (r.url, r.router))
            .collect();
        assert_eq!(
            routes,
            vec![
                ("/".to_owned(), "app"),
                ("/about".to_owned(), "app"),
                ("/api/hello".to_owned(), "pages"),
                ("/api/posts".to_owned(), "app"),
                ("/blog/[slug]".to_owned(), "app"),
                ("/legacy".to_owned(), "pages"),
            ]
        );
        let api = next_routes(&root)
            .into_iter()
            .find(|r| r.url == "/api/posts")
            .unwrap();
        assert_eq!(api.kind, RouteKind::Api(vec!["GET".into(), "POST".into()]));

        let page = root.join("src/app/page.tsx");
        assert_eq!(
            resolve_import(&root, &page, "@/components/Button"),
            Some(root.join("src/components/Button.tsx"))
        );
        assert_eq!(
            resolve_import(&root, &page, "../components/ui"),
            Some(root.join("src/app/../components/ui/index.ts"))
        );
        assert_eq!(resolve_import(&root, &page, "react"), None);

        let text =
            "import { Button } from '@/components/Button';\nconst x = <Button size=\"s\" />;";
        assert_eq!(import_at(text, 28).as_deref(), Some("@/components/Button"));
        assert_eq!(import_at(text, 60), None);
        assert_eq!(
            component_at(text, text.find("Button size").unwrap() + 2).as_deref(),
            Some("Button")
        );
        assert_eq!(component_at(text, text.find("size").unwrap()), None);
        let _ = std::fs::remove_dir_all(&root);

        let react = project(&[("package.json", r#"{"devDependencies":{"react":"18"}}"#)]);
        assert_eq!(detect(&react), Some(JsKind::React));
        assert_eq!(package_manager(&react), "npm");
        let _ = std::fs::remove_dir_all(&react);
    }
}
